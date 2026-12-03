import json
import subprocess
import sys
from pathlib import Path
from typing import Any, Dict, Iterator, List

import pytest

from phonedriver import (
    ERROR_CLASSES,
    AssertFailed,
    NotAsExpected,
    Phone,
    PhonedriverError,
    ServerError,
    connect,
    with_phone,
)

HERE = Path(__file__).parent
FAKE = [sys.executable, str(HERE / "fake_phonedriver.py")]
ERRORS: List[Dict[str, Any]] = json.loads((HERE / ".." / ".." / "sdk" / "errors.json").read_text(encoding="utf-8"))["errors"]


@pytest.fixture
def logged(tmp_path: Path) -> Iterator[Phone]:
    log = tmp_path / "log"
    p = Phone("android:emulator-5554", bin=FAKE, env={"FAKE_LOG": str(log)})
    p.log_path = log  # type: ignore[attr-defined]
    yield p
    p.close()


def sent(p: Phone) -> List[Dict[str, Any]]:
    lines = Path(p.log_path).read_text(encoding="utf-8").splitlines()  # type: ignore[attr-defined]
    return [json.loads(l)["params"] for l in lines if json.loads(l).get("method") == "tools/call"]


def test_tap_sends_its_target_and_options_by_their_wire_names_with_the_device(logged: Phone) -> None:
    reply = logged.tap("Sign in", count=2, role="button")
    assert reply.text.startswith("ok tap")
    assert sent(logged)[-1] == {
        "name": "tap",
        "arguments": {"target": "Sign in", "count": 2, "role": "button", "device": "android:emulator-5554"},
    }


def test_a_python_keyword_option_is_sent_under_its_wire_name(logged: Phone) -> None:
    logged.scroll("down", in_="@e4", until="Done")
    assert sent(logged)[-1]["arguments"] == {"direction": "down", "in": "@e4", "until": "Done", "device": "android:emulator-5554"}


def test_find_returns_parsed_elements(logged: Phone) -> None:
    assert [(e.ref, e.role, e.label) for e in logged.find("sign")] == [("@e1", "button", "Sign in")]


def test_back_is_the_back_key(logged: Phone) -> None:
    logged.back()
    assert sent(logged)[-1]["arguments"] == {"key": "back", "device": "android:emulator-5554"}


def test_check_reads_a_value_and_raises_not_as_expected_with_the_reading(logged: Phone) -> None:
    assert logged.check("Total", equals="€24.99").value == "€24.99"
    with pytest.raises(NotAsExpected) as e:
        logged.check("Total", equals="€1.00")
    assert (e.value.kind, e.value.code, e.value.data["expected"]) == ("not_as_expected", -32027, "€1.00")
    assert sent(logged)[-1]["arguments"]["steps"] == [{"tool": "check", "target": "Total", "equals": "€1.00"}]


def test_check_as_is_sent_as_as(logged: Phone) -> None:
    assert logged.check("Total", as_="grand total").text.endswith("· grand total")
    assert sent(logged)[-1]["arguments"]["steps"] == [{"tool": "check", "target": "Total", "as": "grand total"}]


def test_set_takes_a_map_or_a_list(logged: Phone) -> None:
    logged.set({"Name": "Ada"})
    assert sent(logged)[-1]["arguments"]["fields"] == [{"field": "Name", "value": "Ada"}]
    logged.set([{"field": "Pin", "value": "1234", "secret": True}])
    assert sent(logged)[-1]["arguments"]["fields"] == [{"field": "Pin", "value": "1234", "secret": True}]


def test_screenshot_gives_the_png_and_the_size_line(logged: Phone) -> None:
    shot = logged.screenshot(marks=True)
    assert shot.png == b"not really a png"
    assert shot.text == "360x800 at scale 1"


ASSERTS = [
    (lambda p: p.assert_text("Order placed", timeout_ms=0), {"that": "text", "text": "Order placed", "timeout_ms": 0}),
    (lambda p: p.assert_no_text("Error"), {"that": "no-text", "text": "Error"}),
    (lambda p: p.assert_value("Total", "€24.99", timeout_ms=100), {"that": "value", "target": "Total", "equals": "€24.99", "timeout_ms": 100}),
    (lambda p: p.assert_screen("Cart"), {"that": "screen", "text": "Cart"}),
    (
        lambda p: p.assert_pixels("home.png", region="0,40,80,80", tolerance=1.5, update=True),
        {"that": "pixels", "baseline": "home.png", "region": "0,40,80,80", "tolerance": 1.5, "update": True},
    ),
    (lambda p: p.assert_audit(), {"that": "audit"}),
    (lambda p: p.assert_net_clean(), {"that": "net-clean"}),
    (lambda p: p.assert_net_seen("/api/cart", timeout_ms=1000), {"that": "net-seen", "text": "/api/cart", "timeout_ms": 1000}),
]


@pytest.mark.parametrize("run, step", ASSERTS, ids=[s["that"] for _, s in ASSERTS])
def test_each_assert_is_one_batch_step_with_its_own_time_limit(logged: Phone, run: Any, step: Dict[str, Any]) -> None:
    assert f"asserted {step['that']}" in run(logged).text
    assert sent(logged)[-1] == {"name": "batch", "arguments": {"steps": [{"tool": "assert", **step}], "device": "android:emulator-5554"}}


def test_an_assert_that_does_not_hold_raises_assert_failed_with_what_it_saw(logged: Phone) -> None:
    with pytest.raises(AssertionError) as caught:
        logged.assert_text("Receipt")
    e = caught.value
    assert isinstance(e, AssertFailed)
    assert (e.kind, e.code) == ("assert_failed", -32032)
    assert {k: e.data[k] for k in ("kind", "expected", "actual", "waited_ms")} == {
        "kind": "text", "expected": '"Receipt" on the screen', "actual": '"Cart"', "waited_ms": 5000,
    }


@pytest.mark.parametrize("kind", ERRORS, ids=[e["name"] for e in ERRORS])
def test_every_refusal_kind_is_its_own_class_with_code_hint_and_screen(kind: Dict[str, Any]) -> None:
    with with_phone(bin=FAKE) as phone:
        with pytest.raises(PhonedriverError) as caught:
            phone.tap(f"refuse:{kind['name']}")
    err = caught.value
    assert isinstance(err, ERROR_CLASSES[kind["name"]])
    assert (err.kind, err.code) == (kind["name"], kind["code"])
    assert err.hint is not None and err.hint.startswith(f"{kind['name']} hint")
    assert ("pass `device` to connect()" in err.hint) == (kind["name"] in ("ambiguous_device", "no_device"))
    assert err.screen == f"screen of {kind['name']}"
    assert f"hint: {kind['name']} hint" in str(err)


def test_an_assertion_failure_is_a_python_assertion_error() -> None:
    assert issubclass(AssertFailed, AssertionError)


def test_a_typed_secret_is_in_no_reply_no_error_and_no_exception_text() -> None:
    secret = "hunter2-hunter2"
    seen: List[str] = []
    with with_phone(bin=FAKE) as phone:
        seen.append(repr(vars(phone.type(secret, into="Password", secret=True))))
        seen.append(repr(vars(phone.set([{"field": "Password", "value": secret, "secret": True}]))))
        with pytest.raises(PhonedriverError) as e:
            phone.type(secret, into="refuse:secret_field", secret=True)
        seen += [str(e.value), repr(e.value), repr(vars(e.value))]
    assert all(secret not in s for s in seen), seen


def test_a_missing_binary_is_a_server_error_that_says_what_to_do() -> None:
    with pytest.raises(ServerError, match="pass `bin`"):
        connect(bin="phonedriver-that-is-not-here")


def test_a_start_slower_than_the_call_timeout_connects_and_only_the_hung_call_times_out() -> None:
    with with_phone(bin=FAKE, call_timeout=0.3, env={"FAKE_START_MS": "1000"}) as phone:
        with pytest.raises(ServerError, match="tools/call got no answer in 0.3 s"):
            phone.call("hang")


def test_a_connect_that_fails_leaves_no_server_running(monkeypatch: pytest.MonkeyPatch) -> None:
    started: List["subprocess.Popen[str]"] = []

    class Kept(subprocess.Popen):  # type: ignore[type-arg]
        def __init__(self, *args: Any, **kwargs: Any) -> None:
            super().__init__(*args, **kwargs)
            started.append(self)

    monkeypatch.setattr(subprocess, "Popen", Kept)
    with pytest.raises(ServerError, match="not today"):
        connect(bin=FAKE, env={"FAKE_INIT_ERROR": "1"})
    alive = started[0].poll() is None
    if alive:
        started[0].kill()
    assert not alive, "the server of the failed connect is still running"


def test_a_server_that_exits_mid_call_fails_the_call_and_the_next() -> None:
    with with_phone(bin=FAKE) as phone:
        with pytest.raises(ServerError):
            phone.call("die")
        with pytest.raises(ServerError):
            phone.tap("x")


def test_an_answer_written_just_before_the_server_exits_is_still_delivered() -> None:
    with with_phone(bin=FAKE) as phone:
        assert phone.call("answer_then_die").text == "last words"
        with pytest.raises(ServerError):
            phone.tap("x")


def test_a_call_the_server_never_answers_fails_after_the_timeout() -> None:
    with with_phone(bin=FAKE, call_timeout=0.3) as phone:
        with pytest.raises(ServerError, match="no answer"):
            phone.call("hang")
