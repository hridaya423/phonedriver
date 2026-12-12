import asyncio
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any, Callable, Dict, Iterator, List, Optional, Tuple

import pytest

from phonedriver import (
    ERROR_CLASSES,
    SPECS,
    AssertFailed,
    AsyncPhone,
    NeedsApproval,
    NeedsUser,
    NotFound,
    NotAsExpected,
    NotSettled,
    Phone,
    PhonedriverError,
    Screenshot,
    ServerError,
    _transport,
    async_connect,
    async_phone,
    connect,
    socket_path,
    with_phone,
)
from phonedriver._results import Forked, Forks, Recording, ReplayReply
from phonedriver._workflows import replay_reply, store_shots_reply
from phonedriver.phone import _call_timeout

HERE = Path(__file__).parent
SHARED = HERE / ".." / ".." / "sdk"
NODE = shutil.which("node") or "node"
BIN = [NODE, str((SHARED / "fake-phonedriver.mjs").resolve())]
ERRORS: List[Dict[str, Any]] = json.loads((SHARED / "errors.json").read_text(encoding="utf-8"))["errors"]
WIRE: Dict[str, Any] = json.loads((SHARED / "wire.json").read_text(encoding="utf-8"))
COMMANDS: Dict[str, Any] = json.loads((SHARED / "cli.json").read_text(encoding="utf-8"))
VECTORS: List[Dict[str, Any]] = json.loads((SHARED / "test" / "socket-vectors.json").read_text(encoding="utf-8"))["cases"]
RESERVED = {"in", "as", "from", "type", "async", "await", "is", "not", "or", "and", "global"}
CLEAN = ["PHONEDRIVER_DEVICE", "PHONEDRIVER_GUARD", "PHONEDRIVER_ASK", "PHONEDRIVER_FILES", "PHONEDRIVER_APP_SCOPE", "PHONEDRIVER_BIN"]


@pytest.fixture(autouse=True)
def clean(monkeypatch: pytest.MonkeyPatch) -> None:
    for name in CLEAN:
        monkeypatch.delenv(name, raising=False)


def read_lines(path: str) -> List[Any]:
    if not os.path.exists(path):
        return []
    return [json.loads(l) for l in Path(path).read_text(encoding="utf-8").splitlines() if l]


class Fake:
    def __init__(self, extra: Optional[Dict[str, str]] = None) -> None:
        self.dir = tempfile.mkdtemp(prefix="pdsdk-")
        socket = rf"\\.\pipe\{os.path.basename(self.dir)}" if sys.platform == "win32" else os.path.join(self.dir, "d.sock")
        self.env = {
            "PHONEDRIVER_SOCKET": socket,
            "FAKE_LOG": os.path.join(self.dir, "log"),
            "FAKE_ARGV": os.path.join(self.dir, "argv"),
            "FAKE_PID": os.path.join(self.dir, "pid"),
            **(extra or {}),
        }
        self.child: Optional["subprocess.Popen[bytes]"] = None

    def serve(self) -> "Fake":
        self.child = subprocess.Popen([*BIN, "serve"], env={**os.environ, **self.env})
        deadline = time.monotonic() + 10
        while not os.path.exists(self.env["FAKE_PID"]) or not self.listening():
            assert time.monotonic() < deadline, "the fake daemon did not start"
            time.sleep(0.01)
        return self

    def kill(self) -> None:
        os.kill(int(Path(self.env["FAKE_PID"]).read_text()), 9)
        if self.child:
            self.child.wait()
            self.child = None
        time.sleep(0.2)

    def restart(self) -> "Fake":
        for name in ("FAKE_PID", "PHONEDRIVER_SOCKET"):
            if sys.platform != "win32" or name == "FAKE_PID":
                os.unlink(self.env[name])
        return self.serve()

    def listening(self) -> bool:
        path = self.env["PHONEDRIVER_SOCKET"]
        if sys.platform == "win32":
            return os.path.basename(path) in os.listdir("\\\\.\\pipe\\")
        return os.path.exists(path)

    def lines(self) -> List[Dict[str, Any]]:
        return read_lines(self.env["FAKE_LOG"])

    def sent(self) -> List[List[Any]]:
        return [
            [m["method"], {k: v for k, v in m["params"].items() if k != "session"}]
            for m in self.lines()
            if m.get("method") not in (None, "hello", "shutdown")
        ]

    def argv(self) -> List[List[str]]:
        return read_lines(self.env["FAKE_ARGV"])

    def stop(self) -> None:
        if self.child:
            self.child.kill()
            self.child.wait()
        elif os.path.exists(self.env["FAKE_PID"]):
            try:
                os.kill(int(Path(self.env["FAKE_PID"]).read_text()), 9)
            except OSError:
                pass
        shutil.rmtree(self.dir, ignore_errors=True)


@pytest.fixture
def fakes() -> Iterator[Any]:
    made: List[Tuple[Fake, List[Phone]]] = []

    def phone(extra: Optional[Dict[str, str]] = None, **options: Any) -> Tuple[Phone, Fake]:
        at = Fake(extra).serve()
        made.append((at, []))
        p = Phone.connect("fake:1", bin=BIN, env=at.env, **options)
        made[-1][1].append(p)
        return p, at

    yield phone
    for at, phones in made:
        for p in phones:
            p.close()
        at.stop()


@pytest.fixture(scope="module")
def wired() -> Iterator[Tuple[Phone, Fake]]:
    saved = {k: os.environ.pop(k) for k in CLEAN if k in os.environ}
    at = Fake().serve()
    p = Phone(WIRE["device"], bin=BIN, env=at.env)
    yield p, at
    p.close()
    at.stop()
    os.environ.update(saved)


def py(name: str) -> str:
    return f"{name}_" if name in RESERVED and name != "type" else name


@pytest.mark.parametrize("case", WIRE["cases"], ids=[f"{i}-{c['verb']}" for i, c in enumerate(WIRE["cases"])])
def test_each_verb_sends_the_daemon_what_the_table_says(wired: Tuple[Phone, Fake], case: Dict[str, Any]) -> None:
    phone, at = wired
    mark = len(at.sent())
    getattr(phone, case["verb"])(*case["args"], **{py(k): v for k, v in case["options"].items()})
    sent = at.sent()[mark:]
    for _, params in sent:
        if params.get("folder") == os.getcwd():
            params["folder"] = "$CWD"
    assert sent == case["sends"]


def test_every_verb_of_the_table_has_a_case_but_the_ones_the_cli_does() -> None:
    uncovered = ["assert_pixels", "bug", "dev", "diff_builds", "matrix", "replay", "store_shots"]
    assert sorted(set(SPECS) - {c["verb"] for c in WIRE["cases"]}) == uncovered


@pytest.fixture(scope="module")
def commanding() -> Iterator[Tuple[Phone, Fake]]:
    saved = {k: os.environ.pop(k) for k in CLEAN if k in os.environ}
    at = Fake().serve()
    p = Phone(COMMANDS["device"], bin=BIN, env=at.env, cwd=at.dir)
    yield p, at
    p.close()
    at.stop()
    os.environ.update(saved)


@pytest.mark.parametrize("case", COMMANDS["cases"], ids=[f"{i}-{c['verb']}" for i, c in enumerate(COMMANDS["cases"])])
def test_each_cli_backed_verb_runs_the_command_the_table_says(commanding: Tuple[Phone, Fake], case: Dict[str, Any]) -> None:
    phone, at = commanding
    mark = len(at.argv())
    getattr(phone, case["verb"])(*case["args"], **{py(k): v for k, v in case["options"].items()})
    ran = [["$SESSION" if v == phone.session else v for v in a] for a in at.argv()[mark:] if a[0] != "expect"]
    assert ran == [case["argv"]]


def test_a_snapshot_has_its_elements_whole_and_its_text(fakes: Any) -> None:
    phone, _ = fakes()
    shot = phone.snapshot()
    assert '@e1 button "Sign in"' in shot.text
    e = shot.elements[1]
    assert (e.ref, e.role, e.label, e.value, e.hint, e.id) == ("@e2", "textbox", "Email", "ada@example.com", None, "dev.app:id/email_box")
    assert (e.bounds.x, e.bounds.y, e.bounds.w, e.bounds.h) == (0, 200, 360, 60)
    assert (e.state, e.actions, e.source) == (("enabled", "focused"), ("tap", "edit"), "tree")
    assert shot.elements[2].source == "ocr"


@pytest.mark.parametrize(
    "query, refs",
    [("sign", ["@e1"]), ("EMAIL_BOX", ["@e2"]), ("night", ["@e3"]), ("ada@", ["@e2"]), ("sign|dark", ["@e1", "@e3"]), ("switch", ["@e3"]), ("nothing", [])],
)
def test_find_is_what_the_daemons_find_keeps(fakes: Any, query: str, refs: List[str]) -> None:
    phone, _ = fakes()
    assert [e.ref for e in phone.find(query)] == refs


def test_check_gives_the_readings_fields_and_raises_when_equals_differs(fakes: Any) -> None:
    phone, _ = fakes()
    reading = phone.check("Total", equals="€24.99")
    assert (reading.label, reading.value, reading.shown) == ("Total", "€24.99", True)
    assert phone.check("Heading").value is None
    with pytest.raises(NotAsExpected) as e:
        phone.check("Total", equals="€1.00")
    assert (e.value.code, e.value.data["expected"]) == (-32027, "€1.00")


def test_devices_apps_logs_and_shell_are_objects(fakes: Any) -> None:
    phone, _ = fakes()
    devices = phone.devices()
    assert (devices.devices[0].id, devices.devices[0].leased_by, devices.devices[0].lease_idle_s) == ("android:emulator-5554", "other", 4)
    assert devices.text.startswith("android:emulator-5554  Pixel  Android 17")
    assert [(a.name, a.id) for a in phone.apps().apps] == [("Testbed", "dev.phonedriver.testbed")]
    logs = phone.logs()
    assert (logs.app, logs.output, logs.omitted, logs.crash) == ("dev.phonedriver.testbed", "line one\nline two", 3, "java.lang.Boom")
    ran = phone.shell("false")
    assert (ran.exit, ran.stdout, ran.stderr, ran.timed_out, ran.ms) == (2, "out", "bad", False, 7)
    assert "exit 2" in ran.text


def test_an_actions_text_is_its_summary_and_the_screen_and_its_data_is_the_daemons(fakes: Any) -> None:
    phone, _ = fakes()
    reply = phone.tap("Sign in")
    assert reply.text.startswith("ok tap ")
    assert reply.text.endswith(' · verified\n@e1 button "Sign in"')
    assert reply.data["verified"] is True
    assert "Sign in" in reply
    assert phone.perf().data == {"measured": 4, "unmeasured": 0, "notable": []}
    assert "Hello" in phone.snapshot(page=True).text
    assert "Mail: hello" in phone.snapshot(notifications=True).text
    assert (phone.resume().text, phone.resume().data) == ("ok", {})


def test_a_screenshot_has_the_png_and_the_size_and_saves(fakes: Any) -> None:
    phone, at = fakes()
    shot = phone.screenshot(marks=True)
    assert isinstance(shot, Screenshot)
    assert (shot.png, shot.width, shot.height, shot.text) == (b"not really a png", 360, 800, "360x800 at scale 1")
    shot.save(os.path.join(at.dir, "a.png"))
    assert Path(at.dir, "a.png").read_bytes() == b"not really a png"


def test_a_batch_that_stops_raises_the_failed_steps_own_error(fakes: Any) -> None:
    phone, _ = fakes()
    assert len(phone.batch([{"tool": "press", "key": "back"}]).steps) == 1
    with pytest.raises(NotFound) as e:
        phone.batch([{"tool": "press", "key": "back"}, {"tool": "tap", "target": "Missing"}])
    assert (e.value.data["step"], e.value.screen) == (2, "screen after")
    with pytest.raises(NotSettled) as stopped:
        phone.set({"Stuck": "x"})
    assert "set" in stopped.value.data


def test_what_a_step_may_not_carry_is_refused_before_anything_is_sent(fakes: Any) -> None:
    phone, at = fakes()
    for step in [{"tool": "tap", "target": "a", "device": "x"}, {"tool": "tap", "target": "a", "autonomous": True}, {"tool": "fly"}, {"target": "a"}]:
        with pytest.raises(PhonedriverError):
            phone.batch([step])
    with pytest.raises(PhonedriverError):
        phone.set({"1,2": "x"})
    with pytest.raises(PhonedriverError):
        phone.swipe(to="@e1")
    assert at.sent() == []


@pytest.fixture(scope="module")
def refusing() -> Iterator[Phone]:
    at = Fake().serve()
    p = Phone(bin=BIN, env=at.env)
    yield p
    p.close()
    at.stop()


@pytest.mark.parametrize("kind", [e for e in ERRORS if e["code"] is not None], ids=[e["name"] for e in ERRORS if e["code"] is not None])
def test_every_refusal_kind_is_its_own_class_with_code_hint_and_screen(refusing: Phone, kind: Dict[str, Any]) -> None:
    with pytest.raises(PhonedriverError) as caught:
        refusing.tap(f"refuse:{kind['name']}")
    err = caught.value
    assert isinstance(err, ERROR_CLASSES[kind["name"]])
    assert (err.kind, err.code, err.reason) == (kind["name"], kind["code"], f"{kind['name']} message")
    assert err.hint is not None and err.hint.startswith(f"{kind['name']} hint")
    assert ("pass `device` to connect()" in err.hint) == (kind["name"] in ("ambiguous_device", "no_device"))
    assert err.screen == f"screen of {kind['name']}"
    assert f"hint: {kind['name']} hint" in str(err)


def test_an_assert_that_does_not_hold_is_an_assertion_error(refusing: Phone) -> None:
    assert issubclass(AssertFailed, AssertionError)
    with pytest.raises(AssertionError) as caught:
        refusing.assert_text("Receipt")
    assert isinstance(caught.value, AssertFailed)
    assert caught.value.data["actual"] == '"Cart"'


def test_a_typed_secret_is_in_no_reply_and_no_error(fakes: Any) -> None:
    phone, _ = fakes()
    secret = "hunter2-hunter2"
    seen: List[str] = []
    seen.append(repr(vars(phone.type(secret, into="Password", secret=True))))
    seen.append(repr(vars(phone.set([{"field": "Password", "value": secret, "secret": True}]))))
    seen.append(repr(vars(phone.shell(f"echo {secret}", secret=True))))
    refused: List[Callable[[], object]] = [
        lambda: phone.type(secret, into="refuse:secret_field", secret=True),
        lambda: phone.batch([{"tool": "type", "text": secret, "secret": True, "device": "x"}]),
    ]
    for bad in refused:
        with pytest.raises(PhonedriverError) as e:
            bad()
        seen += [str(e.value), repr(e.value), repr(vars(e.value))]
    assert len(seen) == 9
    assert all(secret not in s for s in seen), seen


def test_hello_names_an_sdk_client_with_a_session_close_releases_before_it_hangs_up() -> None:
    at = Fake().serve()
    try:
        phone = Phone.connect("fake:1", bin=BIN, env=at.env)
        phone.tap("A")
        phone.close()
        phone.close()
        hello, tap, release = [l for l in at.lines() if "method" in l]
        session = hello["params"]["session"]
        assert hello["params"] == {"version": _transport.VERSION, "client": "sdk", "progress": False, "session": session, "app_scope": ""}
        assert session.startswith(f"sdk-{os.getpid()}-")
        assert (tap["params"]["session"], release["method"], release["params"]) == (session, "release", {"session": session})
        time.sleep(0.2)
        assert any(l.get("closed") for l in at.lines())
        with pytest.raises(ServerError):
            phone.tap("B")
    finally:
        at.stop()


def test_close_leaks_no_descriptor_and_starts_no_thread(fakes: Any) -> None:
    _, at = fakes()
    threads = threading.active_count()

    def count() -> int:
        return len(os.listdir("/dev/fd")) if sys.platform != "win32" else 0

    before = count()
    for _ in range(20):
        with with_phone(bin=BIN, env=at.env) as phone:
            phone.tap("A")
    assert (count(), threading.active_count()) == (before, threads)


def test_the_guards_environment_is_the_agents(fakes: Any) -> None:
    phone, at = fakes({"PHONEDRIVER_ASK": "send, delete"})
    phone.tap("A")
    assert at.sent()[-1][1]["ask"] == ["send", "delete"]
    phone, at = fakes({"PHONEDRIVER_GUARD": "off"})
    phone.tap("A")
    phone.shell("id")
    assert (at.sent()[0][1]["approval"], at.sent()[1][1]["force"]) == ("autonomous", True)
    phone, at = fakes({"PHONEDRIVER_ASK": "sned"})
    with pytest.raises(PhonedriverError, match="PHONEDRIVER_ASK"):
        phone.tap("A")
    assert at.sent() == []
    phone, at = fakes({"PHONEDRIVER_APP_SCOPE": " com.b, com.a ,com.b"})
    assert at.lines()[0]["params"]["app_scope"] == "com.a,com.b"


def test_with_no_daemon_listening_the_binary_starts_one() -> None:
    at = Fake()
    try:
        with with_phone(bin=BIN, env=at.env) as phone:
            phone.tap("A")
        assert at.argv()[0][:2] == ["expect", "--session"]
    finally:
        at.stop()


def test_a_binary_that_is_missing_or_cannot_start_the_daemon_is_a_server_error() -> None:
    at = Fake({"FAKE_NO_DAEMON": "1"})
    try:
        with pytest.raises(ServerError, match="pass `bin`"):
            connect(bin="phonedriver-that-is-not-here", env=at.env)
        with pytest.raises(ServerError, match="the daemon did not start"):
            connect(bin=BIN, env=at.env)
    finally:
        at.stop()


def greeted(at: Fake) -> List[str]:
    return [l["params"]["version"] for l in at.lines() if l.get("method") == "hello"]


@pytest.mark.parametrize("version", [_transport.VERSION, "0.2.0", "0.2.7", "0.10.0", "1.0.0"])
def test_a_daemon_of_the_binarys_version_is_joined_at_that_version(fakes: Any, version: str) -> None:
    _, at = fakes({"FAKE_VERSION": version})
    assert greeted(at) == ([version] if version == _transport.VERSION else [_transport.VERSION, version])


def refused_as_too_old(env: Dict[str, str]) -> None:
    with pytest.raises(PhonedriverError) as e:
        connect(bin=BIN, env=env)
    assert (e.value.kind, e.value.code) == ("version_mismatch", -32010)
    assert re.search(r"is 0\.1\.9.*needs 0\.2\.0 or newer", e.value.reason), e.value.reason
    assert "Upgrade phonedriver to 0.2.0" in (e.value.hint or "")


def test_a_binary_older_than_0_2_0_does_not_join_its_own_daemon_and_leaves_it_running() -> None:
    at = Fake({"FAKE_VERSION": "0.1.9"}).serve()
    try:
        refused_as_too_old(at.env)
        assert (greeted(at), [l for l in at.lines() if l.get("method") == "shutdown"]) == ([_transport.VERSION], [])
    finally:
        at.stop()


def test_a_binary_older_than_0_2_0_that_cannot_start_a_daemon_is_a_version_mismatch() -> None:
    at = Fake({"FAKE_VERSION": "0.1.9"})
    try:
        refused_as_too_old(at.env)
    finally:
        at.stop()


def test_a_daemon_older_than_the_binary_is_replaced_by_one_of_the_binarys_version() -> None:
    at = Fake({"FAKE_VERSION": "0.1.9"}).serve()
    try:
        with connect(bin=BIN, env={**at.env, "FAKE_VERSION": "0.2.0"}):
            assert len([l for l in at.lines() if l.get("method") == "shutdown"]) == 1
    finally:
        at.stop()


@pytest.mark.parametrize("how", ["answers and stays", "refuses", "silent"])
def test_a_daemon_that_will_not_stop_is_given_up_on_not_dialed_forever(monkeypatch: pytest.MonkeyPatch, how: str) -> None:
    monkeypatch.setattr(_transport, "_READY_WAIT", 0.5)
    at = Fake({"FAKE_VERSION": "0.2.0", "FAKE_WEDGED": how}).serve()
    ended: List[BaseException] = []

    def join() -> None:
        try:
            connect(bin=BIN, env={**at.env, "FAKE_VERSION": "0.2.7"}).close()
        except BaseException as e:
            ended.append(e)

    try:
        thread = threading.Thread(target=join, daemon=True)
        thread.start()
        thread.join(10)
        assert not thread.is_alive(), "still dialing after 10 s"
        assert len([l for l in at.lines() if l.get("method") == "shutdown"]) == 1
        assert len(ended) == 1 and isinstance(ended[0], ServerError), ended
        assert re.search(r"did not stop in 0\.5 s.*phonedriver daemon stop", ended[0].reason), ended[0].reason
    finally:
        at.stop()


def test_a_hello_the_daemon_refuses_is_raised_as_it_is() -> None:
    at = Fake({"FAKE_HELLO_ERROR": "1"}).serve()
    try:
        with pytest.raises(PhonedriverError) as e:
            connect(bin=BIN, env=at.env)
        assert e.value.kind == "scope_mismatch"
    finally:
        at.stop()


def test_a_call_that_times_out_is_dropped_and_its_late_answer_is_not_the_next_calls(fakes: Any) -> None:
    phone, _ = fakes(call_timeout=0.2)
    with pytest.raises(ServerError, match="slow got no answer in 0.2 s"):
        phone.call("slow", {"ms": 300})
    assert phone.tap("A").text.startswith("ok tap")
    time.sleep(0.2)
    assert '"B"' in phone.tap("B").text
    with pytest.raises(ServerError, match="no answer"):
        phone.call("hang")


def test_calls_from_several_threads_run_one_at_a_time(fakes: Any) -> None:
    phone, at = fakes()
    threads = [threading.Thread(target=phone.tap, args=(name,)) for name in "ABCDEF"]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    assert sorted(p["action"]["target"]["text"] for _, p in at.sent()) == list("ABCDEF")


def test_a_call_that_timed_out_does_not_hold_up_the_next_on_a_connection_of_its_own(fakes: Any) -> None:
    phone, at = fakes(call_timeout=0.3)
    first = phone.session
    with pytest.raises(ServerError, match="no answer in 0.3 s.*new session"):
        phone.call("hang")
    assert phone.tap("A").text.startswith("ok tap")
    assert phone.session != first
    assert len(greeted(at)) == 2
    assert any(l.get("closed") for l in at.lines())


def acted(at: Fake) -> List[Dict[str, Any]]:
    return [l for l in at.lines() if l.get("method") == "act"]


def asked_devices(at: Fake) -> int:
    return len([l for l in at.lines() if l.get("method") == "devices"])


def test_while_the_daemon_still_runs_the_timed_out_call_the_next_waits_for_the_device(fakes: Any) -> None:
    phone, at = fakes(call_timeout=0.5)
    with pytest.raises(ServerError, match="no answer"):
        phone.call("slow", {"ms": 800})
    assert phone.tap("A").text.startswith("ok tap")
    assert len(acted(at)) == 1
    assert asked_devices(at) > 0, "the devices were asked who holds them"


def test_a_command_waits_for_the_timed_out_call_to_let_the_device_go_and_runs_once(fakes: Any) -> None:
    phone, at = fakes(call_timeout=0.3)
    with pytest.raises(ServerError, match="no answer"):
        phone.call("slow", {"ms": 900})
    assert phone.replay("held.steps", call_timeout=5).arrived == "Cart"
    assert len([a for a in at.argv() if a[-1] == "held.steps"]) == 1
    asked = asked_devices(at)
    assert asked > 0
    phone.tap("A")
    assert asked_devices(at) == asked, "a session that let go is not waited for again"


def test_standing_orders_kept_are_set_again_on_the_session_a_reconnect_opens_until_cleared(fakes: Any) -> None:
    phone, at = fakes(call_timeout=0.3)
    phone.tap("A", expect=["alerts:allow"], keep=True)
    first = phone.session
    with pytest.raises(ServerError, match="no answer"):
        phone.call("hang")
    phone.tap("B")
    second = phone.session

    def expects() -> List[List[Any]]:
        return [[l["params"].get("set"), l["params"].get("clear"), l["params"]["session"]] for l in at.lines() if l.get("method") == "expect"]

    assert expects() == [[["alerts:allow"], None, first], [["alerts:allow"], None, second]]
    methods = [l["method"] for l in at.lines() if l.get("method") not in (None, "devices") and l["params"].get("session") == second]
    assert methods[:3] == ["hello", "expect", "act"]
    phone.call("expect", {"clear": True})
    with pytest.raises(ServerError, match="no answer"):
        phone.call("hang")
    phone.tap("C")
    assert expects()[2:] == [[None, True, second]]


def test_a_device_another_session_holds_is_refused_at_once(fakes: Any) -> None:
    phone, at = fakes()
    with pytest.raises(PhonedriverError) as e:
        phone.tap("refuse:device_busy")
    assert e.value.kind == "device_busy"
    assert len(acted(at)) == 1


def test_a_per_call_timeout_is_the_calls_own(fakes: Any) -> None:
    phone, _ = fakes()
    with pytest.raises(ServerError, match="act got no answer in 0.2 s"):
        phone.launch("hang:app", call_timeout=0.2)
    assert phone.tap("A").text.startswith("ok tap")


def test_a_call_in_flight_when_the_daemon_goes_is_not_sent_again_and_the_next_reconnects(fakes: Any) -> None:
    phone, at = fakes()
    with pytest.raises(ServerError):
        phone.call("die")
    assert phone.tap("x").text.startswith("ok tap")
    assert len([l for l in at.lines() if l.get("method") == "die"]) == 1
    assert len(greeted(at)) == 2


def test_a_daemon_that_was_stopped_between_calls_is_reconnected_to_without_an_error(fakes: Any) -> None:
    phone, at = fakes()
    phone.tap("A")
    at.kill()
    assert '"B"' in phone.tap("B").text


def test_a_reconnect_that_fails_does_not_brick_the_phone(fakes: Any) -> None:
    phone, at = fakes({"FAKE_NO_DAEMON": "1"})
    at.kill()
    with pytest.raises(ServerError, match="the daemon did not start"):
        phone.tap("A")
    at.restart()
    assert '"B"' in phone.tap("B").text
    phone.close()
    with pytest.raises(ServerError, match="closed"):
        phone.tap("C")


@pytest.mark.parametrize(
    "extra", [{"FAKE_OTHERS": "1"}, {"FAKE_OTHERS": "none"}, {"FAKE_LIVE_LEASE": "1"}], ids=["another client", "who else is not said", "a live lease"]
)
def test_a_daemon_of_another_version_is_left_running_when_it_may_be_in_use(extra: Dict[str, str]) -> None:
    at = Fake({"FAKE_VERSION": "0.2.0", **extra}).serve()
    try:
        with pytest.raises(PhonedriverError) as e:
            connect(bin=BIN, env={**at.env, "FAKE_VERSION": "0.2.7"})
        assert e.value.kind == "version_mismatch"
        assert "phonedriver daemon stop" in (e.value.hint or "")
        assert [l for l in at.lines() if l.get("method") == "shutdown"] == []
    finally:
        at.stop()


def test_a_phone_made_directly_connects_at_its_first_call_not_when_it_is_made() -> None:
    at = Fake()
    try:
        phone = Phone("fake:1", bin=BIN, env=at.env)
        assert (at.argv(), phone.session.startswith("sdk-")) == ([], True)
        session = phone.session
        phone.tap("A")
        assert (at.argv()[0][:2], phone.session) == (["expect", "--session"], session)
        phone.close()
        Phone("fake:1", bin=BIN, env=at.env).close()
        assert len(at.argv()) == 1
    finally:
        at.stop()


def test_with_a_phone_connects_on_the_way_in() -> None:
    at = Fake({"FAKE_NO_DAEMON": "1"})
    try:
        phone = Phone(bin=BIN, env=at.env)
        with pytest.raises(ServerError, match="the daemon did not start"):
            with phone:
                pass
    finally:
        at.stop()


def test_replay_answers_with_what_json_counted_and_timed(fakes: Any) -> None:
    phone, _ = fakes()
    ran = phone.replay("scene.steps")
    assert (ran.ok, ran.steps, ran.verified, ran.ms, ran.asserted, ran.arrived, ran.devices) == (True, 3, 1, 1260, 1, "Cart", 2)
    assert ran.assertions == [{"step": 2, "ok": True, "summary": 'text "Done" is on the screen'}]
    assert [(l.step, l.as_, l.ms, l.within_ms) for l in ran.latency] == [(3, "bob", 72, 20000)]
    assert re.search(r'arrived at "Cart" · 3 steps on 2 devices in 1\.3 s.*\n.*Done.*\n.*72 ms of 20000 ms', ran.text), ran.text
    assert ran.data["ms"] == 1260
    saved = phone.replay("flow.steps", save=True)
    assert (saved.steps, saved.path, saved.text) == (2, "flow.steps", "saved 2 steps to flow.steps")


def test_a_failed_assertion_of_a_replay_is_the_one_that_did_not_hold_with_the_others(fakes: Any) -> None:
    phone, _ = fakes()
    with pytest.raises(AssertFailed) as e:
        phone.replay("fail6k.steps")
    assert (e.value.data["step"], e.value.data["actual"], len(e.value.data["assertions"])) == (2, "differs", 2)


def test_fork_fork_list_and_record_have_their_fields_and_the_text_and_data_they_had(fakes: Any) -> None:
    phone, _ = fakes()
    forked = phone.fork(n=1)
    assert (forked.of, forked.of_model, forked.ms, forked.forks[0].id) == ("android:emulator-5554", "Pixel", 83, "android:emulator-5556")
    assert json.loads(forked.text) == forked.data
    listed = phone.fork_list().forks[0]
    assert (listed.of, listed.state, listed.leased_by) == ("android:emulator-5554", "booted", None)
    started = phone.record("start", fps=60)
    assert (started.path, started.ms) == ("/tmp/r.mp4", None)
    video = phone.record("stop")
    assert (video.path, video.ms, video.frames, video.width, video.height, video.steps, video.steps_path, video.bytes) == (
        "/tmp/r.mp4", 1200, 30, 1080, 2400, 2, "/tmp/r.steps.jsonl", 5000,
    )


def test_matrix_and_store_shots_answer_with_their_reports_and_a_failed_run_raises_with_it(fakes: Any) -> None:
    phone, _ = fakes()
    matrix = phone.matrix("flow.steps", theme=["dark"])
    assert (matrix.runs, matrix.failed, matrix.findings[0]["kind"]) == (2, [], "clipped")
    with pytest.raises(PhonedriverError) as red:
        phone.matrix("red.steps")
    assert (red.value.kind, len(red.value.data["failed"])) == ("failed", 1)
    assert re.search("1 of 2 runs failed.*step 2 of 3 failed", red.value.reason)
    shots = phone.store_shots("flow.steps")
    assert (shots.shots[0]["exact"], shots.shots[0]["size"]) == (True, "android-phone")
    with pytest.raises(PhonedriverError, match="no shot taken"):
        phone.store_shots("red.steps")
    with pytest.raises(PhonedriverError) as gone:
        phone.matrix("fail4.steps")
    assert gone.value.kind == "device_gone"


def test_diff_builds_says_what_differs_and_reads_the_report_beside_the_page() -> None:
    at = Fake().serve()
    try:
        with connect(bin=BIN, env=at.env, cwd=at.dir) as phone:
            differing = phone.diff_builds("flow.steps", "old.apk", "new.apk", out="d")
            assert (differing.differs, differing.differences[0]["what"]) == (True, "Save became Saved")
            assert differing.report == os.path.join(at.dir, "d", "report.html")
            assert "1 difference" in differing.text
            same = phone.diff_builds("flow.steps", "same.apk", "same2.apk")
            assert (same.differs, same.differences) == (False, [])
            with pytest.raises(PhonedriverError):
                phone.diff_builds("fail1.steps", "a.apk", "b.apk")
    finally:
        at.stop()


def test_bug_writes_a_page_or_hands_back_text_and_dev_goes_down_the_path_once(fakes: Any) -> None:
    phone, _ = fakes()
    page = phone.bug()
    assert (page.path, page.steps_path, page.steps, page.crashes) == ("bug.html", "bug.steps", 3, 1)
    assert phone.bug(md=True).text.startswith("## Bug report")
    pasted = phone.bug(text=True)
    assert (pasted.text, pasted.path, pasted.steps_path) == ("bug text", None, "bug.steps")
    arrived = phone.dev("app.apk", "checkout", vm_service="vm.txt")
    assert (arrived.arrived, arrived.path, arrived.changes) == (True, "checkout", ['+ text "Hi"'])
    with pytest.raises(PhonedriverError, match='did not arrive.*no element matches "Pay"'):
        phone.dev("red.apk", "checkout")


def test_a_command_that_runs_past_the_call_timeout_is_stopped(fakes: Any) -> None:
    phone, _ = fakes(call_timeout=0.7)
    started = time.monotonic()
    ran: List[Tuple[str, Callable[[], object]]] = [
        ("replay did not end in 0.7 s", lambda: phone.replay("sleep.steps")),
        ("save did not end in 0.7 s", lambda: phone.replay("sleep.steps", save=True)),
        ("replay did not end in 0.15 s", lambda: phone.replay("sleep.steps", call_timeout=0.15)),
        ("launch did not end in 0.15 s", lambda: phone.launch("Testbed", path="sleep", call_timeout=0.15)),
        ("assert did not end in 0.15 s", lambda: phone.assert_pixels("sleep.png", call_timeout=0.15)),
        ("matrix did not end in 0.15 s", lambda: phone.matrix("sleep.steps", call_timeout=0.15)),
    ]
    for message, run in ran:
        with pytest.raises(ServerError, match=re.escape(message)):
            run()
    assert time.monotonic() - started < 10
    assert phone.tap("A").text.startswith("ok tap")


def dead(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


def test_a_command_past_its_time_is_stopped_with_every_process_it_started(fakes: Any) -> None:
    phone, at = fakes()
    with pytest.raises(ServerError, match="replay did not end in 0.8 s"):
        phone.replay("orphan.steps", call_timeout=0.8)
    grandchild = int(Path(at.dir, "grandchild").read_text())
    assert dead(grandchild), f"process {grandchild} that the command started still runs"
    assert phone.tap("A").text.startswith("ok tap")


def test_cancelling_a_command_stops_every_process_it_started_before_the_next_call(fakes: Any) -> None:
    _, at = fakes()

    async def main() -> None:
        async with async_phone("fake:1", bin=BIN, env=at.env) as phone:
            with pytest.raises(asyncio.TimeoutError):
                await asyncio.wait_for(phone.replay("orphan.steps"), 0.8)
            assert (await phone.tap("A")).text.startswith("ok tap")
            assert dead(int(Path(at.dir, "grandchild").read_text()))

    asyncio.run(main())


def test_closing_from_another_thread_stops_a_command_in_flight_then_releases(fakes: Any) -> None:
    phone, at = fakes()
    failed: List[BaseException] = []

    def replay() -> None:
        try:
            phone.replay("orphan.steps")
        except BaseException as e:
            failed.append(e)

    running = threading.Thread(target=replay)
    running.start()
    grandchild = Path(at.dir, "grandchild")
    deadline = time.monotonic() + 10
    while not grandchild.exists():
        assert time.monotonic() < deadline
        time.sleep(0.01)
    phone.close()
    running.join(10)
    assert [type(e) for e in failed] == [ServerError]
    assert dead(int(grandchild.read_text()))
    assert [l["method"] for l in at.lines() if l.get("method")] == ["hello", "release"]


def test_the_long_commands_get_an_hour_unless_the_phone_or_the_call_sets_a_time() -> None:
    for verb in ("replay", "matrix", "store_shots", "diff_builds", "bug", "dev"):
        assert _call_timeout(verb) == 3600
    for verb in ("tap", "assert_pixels", "launch", "expect"):
        assert _call_timeout(verb) == 300
    assert _call_timeout("replay", 0.7) == 0.7


def ran(stdout: str, code: int = 0, stderr: str = "") -> "subprocess.CompletedProcess[str]":
    return subprocess.CompletedProcess([], code, stdout, stderr)


def test_a_reply_with_fields_missing_or_in_the_fallback_shape_is_read_not_raised_on() -> None:
    fallback = replay_reply(ran('{"replay": "replayed 3 steps\\n"}'))
    assert [fallback.text, fallback.ok, fallback.steps, fallback.ms, fallback.latency] == ["replayed 3 steps", True, 0, None, []]
    assert ReplayReply("", {"latency": [{}]}).latency[0].ms is None
    assert replay_reply(ran("{}")).text == "replayed 0 steps in 0.0 s"
    forked = Forked("", {"forks": [{"id": "a"}]})
    assert [forked.of, forked.of_model, forked.ms, forked.forks[0].model] == [None, None, None, None]
    assert Forks("", {"forks": [{"id": "a"}]}).forks[0].leased_by is None
    assert Forks("", {}).forks == []
    assert Recording("", {}).path is None


def test_store_shots_that_failed_with_no_failure_listed_say_what_broke() -> None:
    def reason(more: Dict[str, Any], stderr: str = "") -> str:
        with pytest.raises(PhonedriverError) as e:
            store_shots_reply(ran(json.dumps({"shots": [], **more}), 1, stderr))
        return e.value.reason

    assert "fake:2: the device went away" in reason({"broken": ["fake:2: the device went away"]})
    assert "a device's run stopped" in reason({}, "a device's run stopped\n")
    assert "see the manifest" in reason({})


def test_an_answer_written_just_before_the_daemon_goes_is_still_delivered(fakes: Any) -> None:
    phone, _ = fakes()
    assert phone.call("answer_then_die").text == "ok last words"


def test_replay_save_a_launch_path_and_a_pixel_assert_run_the_binary_in_this_session(fakes: Any) -> None:
    phone, at = fakes()
    ran = phone.replay("flow.steps", from_=2, vars={"a": "1"}, any_build=True, screens="kept", expect=["alerts:allow"])
    assert ran.text.startswith('arrived at "Cart"')
    phone.replay("flow.steps", save=True)
    phone.launch("Testbed", path="cart", vars={"n": "2"}, restart=True)
    kept = phone.assert_pixels("home.png", region="0,40,80,80", tolerance=1.5, update=True)
    assert (kept.text, kept.data["ok"]) == ("ok kept the screen as home.png", True)
    tail = ["--session", phone.session, "--device", "fake:1"]
    assert at.argv() == [
        ["replay", "--from", "2", "--var", "a=1", "--any-build", "--screens", "kept", "--json", "--expect", "alerts:allow", *tail, "--", "flow.steps"],
        ["save", "--json", *tail, "--", "flow.steps"],
        ["launch", "--path", "cart", "--var", "n=2", "--restart", *tail, "--", "Testbed"],
        ["assert", "pixels", "--region", "0,40,80,80", "--tolerance", "1.5", "--update", "--json", *tail, "--", "home.png"],
    ]


def test_a_call_that_names_its_own_device_runs_the_binary_on_that_one(fakes: Any) -> None:
    phone, at = fakes()
    phone.call("replay", {"file": "flow.steps", "device": "fake:9"})
    phone.call("launch", {"app": "Testbed", "path": "cart", "device": "fake:9"})
    assert [a[-4:-2] for a in at.argv()] == [["--device", "fake:9"], ["--device", "fake:9"]]
    phone.screenshot()
    with pytest.raises(PhonedriverError, match="needs an earlier screenshot"):
        phone.call("screenshot", {"compare": True, "device": "fake:9"})


def test_a_file_or_app_whose_name_starts_with_a_dash_is_the_commands_value_not_a_flag(fakes: Any) -> None:
    phone, at = fakes()
    phone.replay("--heal.steps")
    phone.replay("-flow.steps", save=True)
    phone.launch("--restart", path="cart")
    phone.assert_pixels("--update.png")
    assert [a[a.index("--") :] for a in at.argv()] == [["--", "--heal.steps"], ["--", "-flow.steps"], ["--", "--restart"], ["--", "--update.png"]]


def test_a_command_that_fails_is_raised_by_its_exit_code_with_what_it_said(fakes: Any) -> None:
    phone, _ = fakes()
    with pytest.raises(AssertFailed) as e:
        phone.replay("fail6.steps")
    assert (e.value.hint, "did not pass" in e.value.reason) == ("look at it", True)
    with pytest.raises(NeedsApproval):
        phone.replay("fail5.steps")
    with pytest.raises(NeedsUser):
        phone.replay("fail3.steps")
    with pytest.raises(PhonedriverError) as failed:
        phone.replay("fail1.steps")
    assert failed.value.kind == "failed"
    with pytest.raises(AssertFailed) as pixels:
        phone.assert_pixels("fail6.png")
    assert pixels.value.data["actual"] == "differs"


def test_screenshot_compare_needs_a_shot_then_compares_the_two_on_this_machine(fakes: Any) -> None:
    phone, at = fakes()
    with pytest.raises(PhonedriverError, match="needs an earlier screenshot"):
        phone.screenshot(compare=True)
    assert '~ "Save" → "Saved"' in phone.screenshot(compare=True).text
    assert at.argv()[-1][:2] == ["screenshot", "--compare"]
    assert at.sent()[-1][0] == "mask"
    assert not os.path.exists(at.argv()[-1][2]), "the pictures are removed"


@pytest.mark.parametrize("case", VECTORS, ids=[f"{c['platform']}: {c['name']}" for c in VECTORS])
def test_the_sockets_path_is_the_daemons(case: Dict[str, Any]) -> None:
    assert socket_path(case["env"], "linux" if case["platform"] == "unix" else "win32") == case["path"]


def test_the_sockets_path_is_this_platforms_by_default() -> None:
    env = {"USERNAME": "ada", "HOME": "/home/ada"}
    assert socket_path(env) == socket_path(env, sys.platform)


def test_a_lone_surrogate_in_phonedriver_home_folds_as_the_replacement_character_the_daemon_reads() -> None:
    assert socket_path({"PHONEDRIVER_HOME": "C:\\\ud800"}, "win32") == socket_path({"PHONEDRIVER_HOME": "C:\\\ufffd"}, "win32")


def test_an_async_phone_has_the_same_calls_and_replies(fakes: Any) -> None:
    _, at = fakes()

    async def main() -> None:
        async with async_phone("fake:1", bin=BIN, env=at.env) as phone:
            assert (await phone.tap("A")).text.startswith("ok tap")
            assert [e.ref for e in await phone.find("sign")] == ["@e1"]
            assert (await phone.replay("flow.steps")).arrived == "Cart"
            assert (await phone.fork(n=1)).of == "android:emulator-5554"
            assert (await phone.call("perf")).data["measured"] == 4
            with pytest.raises(NotFound):
                await phone.tap("refuse:not_found")
        with pytest.raises(ServerError, match="closed"):
            await phone.tap("B")
        await phone.close()

    asyncio.run(main())


def test_an_async_call_does_not_block_the_event_loop_and_calls_run_in_order(fakes: Any) -> None:
    _, at = fakes()

    async def main() -> None:
        async with await async_connect("fake:1", bin=BIN, env=at.env) as phone:
            ticks = 0

            async def tick() -> None:
                nonlocal ticks
                while True:
                    await asyncio.sleep(0.01)
                    ticks += 1

            ticking = asyncio.ensure_future(tick())
            await phone.call("slow", {"ms": 400})
            ticking.cancel()
            assert ticks >= 10
            mark = len(at.sent())
            await asyncio.gather(*(phone.tap(name) for name in "ABCDEF"))
            assert [p["action"]["target"]["text"] for _, p in at.sent()[mark:]] == list("ABCDEF")

    asyncio.run(main())


@pytest.mark.parametrize("hanging", ["a call to the daemon", "a command"])
def test_cancelling_an_async_call_ends_it_and_the_next_one_runs(fakes: Any, hanging: str) -> None:
    _, at = fakes()

    async def main() -> None:
        async with async_phone("fake:1", bin=BIN, env=at.env) as phone:
            first = phone.session
            call = phone.call("hang") if hanging == "a call to the daemon" else phone.replay("sleep.steps")
            started = time.monotonic()
            with pytest.raises(asyncio.TimeoutError):
                await asyncio.wait_for(call, 0.4)
            assert (await phone.tap("A")).text.startswith("ok tap")
            assert time.monotonic() - started < 5
            assert (phone.session != first) == (hanging == "a call to the daemon")

    asyncio.run(main())


def test_an_async_call_cancelled_before_its_turn_is_never_sent(fakes: Any) -> None:
    _, at = fakes()

    async def main() -> None:
        async with async_phone("fake:1", bin=BIN, env=at.env) as phone:
            running = asyncio.ensure_future(phone.call("slow", {"ms": 400}))
            waiting = asyncio.ensure_future(phone.tap("never"))
            await asyncio.sleep(0.1)
            waiting.cancel()
            await running
            await phone.tap("after")
        assert [p["action"]["target"]["text"] for m, p in at.sent() if m == "act"] == ["after"]

    asyncio.run(main())


def test_closing_after_a_cancelled_call_ends_at_once(fakes: Any) -> None:
    _, at = fakes()

    async def main() -> None:
        phone = AsyncPhone("fake:1", bin=BIN, env=at.env)
        with pytest.raises(asyncio.TimeoutError):
            await asyncio.wait_for(phone.call("hang"), 0.3)
        await asyncio.wait_for(phone.close(), 3)

    asyncio.run(main())


def test_an_async_phone_that_is_only_made_does_nothing_and_a_failed_connect_raises() -> None:
    at = Fake({"FAKE_NO_DAEMON": "1"})
    try:
        phone = AsyncPhone(bin=BIN, env=at.env)
        assert at.argv() == []

        async def main() -> None:
            with pytest.raises(ServerError, match="the daemon did not start"):
                await phone.connect()
            await phone.close()
            with pytest.raises(ServerError, match="the daemon did not start"):
                await async_connect(bin=BIN, env=at.env)

        asyncio.run(main())
    finally:
        at.stop()
