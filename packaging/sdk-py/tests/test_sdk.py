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
    connect,
    socket_path,
    with_phone,
)

HERE = Path(__file__).parent
SHARED = HERE / ".." / ".." / "sdk"
NODE = shutil.which("node") or "node"
BIN = [NODE, str((SHARED / "fake-phonedriver.mjs").resolve())]
ERRORS: List[Dict[str, Any]] = json.loads((SHARED / "errors.json").read_text(encoding="utf-8"))["errors"]
WIRE: Dict[str, Any] = json.loads((SHARED / "wire.json").read_text(encoding="utf-8"))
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
        p = Phone("fake:1", bin=BIN, env=at.env, **options)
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
    assert sorted(set(SPECS) - {c["verb"] for c in WIRE["cases"]}) == ["assert_pixels", "replay"]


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
        assert hello["params"] == {"version": "0.2.0", "client": "sdk", "progress": False, "session": session, "app_scope": ""}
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


@pytest.mark.parametrize(
    "version,hellos",
    [("0.2.0", ["0.2.0"]), ("0.2.1", ["0.2.0", "0.2.1"]), ("0.10.0", ["0.2.0", "0.10.0"]), ("1.0.0", ["0.2.0", "1.0.0"])],
)
def test_a_daemon_of_the_binarys_version_is_joined_at_that_version(fakes: Any, version: str, hellos: List[str]) -> None:
    _, at = fakes({"FAKE_VERSION": version})
    assert greeted(at) == hellos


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
        assert (greeted(at), [l for l in at.lines() if l.get("method") == "shutdown"]) == (["0.2.0"], [])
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
    at = Fake({"FAKE_VERSION": "0.2.1", "FAKE_WEDGED": how}).serve()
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
        assert isinstance(ended[0], ServerError), ended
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


def test_a_daemon_that_goes_away_fails_the_call_and_the_next(fakes: Any) -> None:
    phone, _ = fakes()
    with pytest.raises(ServerError):
        phone.call("die")
    with pytest.raises(ServerError):
        phone.tap("x")


def test_an_answer_written_just_before_the_daemon_goes_is_still_delivered(fakes: Any) -> None:
    phone, _ = fakes()
    assert phone.call("answer_then_die").text == "ok last words"


def test_replay_save_a_launch_path_and_a_pixel_assert_run_the_binary_in_this_session(fakes: Any) -> None:
    phone, at = fakes()
    ran = phone.replay("flow.steps", from_=2, vars={"a": "1"}, any_build=True, screens="kept", as_={"bob": "sim:x"}, expect=["alerts:allow"])
    assert ran.text.startswith("ok replay ran")
    phone.replay("flow.steps", save=True)
    phone.launch("Testbed", path="cart", vars={"n": "2"}, restart=True)
    kept = phone.assert_pixels("home.png", region="0,40,80,80", tolerance=1.5, update=True)
    assert (kept.text, kept.data["ok"]) == ("ok kept the screen as home.png", True)
    tail = ["--session", phone.session, "--device", "fake:1"]
    assert at.argv() == [
        ["replay", "--from", "2", "--var", "a=1", "--any-build", "--screens", "kept", "--as", "bob=sim:x", "--expect", "alerts:allow", *tail, "--", "flow.steps"],
        ["save", *tail, "--", "flow.steps"],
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


def test_the_sockets_path_is_the_daemons() -> None:
    assert socket_path({"PHONEDRIVER_SOCKET": "/x/y.sock"}) == "/x/y.sock"
    if sys.platform == "win32":
        assert socket_path({"USERNAME": "ada"}) == r"\\.\pipe\phonedriver-ada"
        assert socket_path({"USERNAME": "ada", "PHONEDRIVER_HOME": r"C:\pd"}).startswith(r"\\.\pipe\phonedriver-ada-")
    else:
        assert socket_path({"HOME": "/home/ada"}) == "/home/ada/.phonedriver/run/daemon.sock"
        assert socket_path({"HOME": "/home/ada", "XDG_RUNTIME_DIR": "/run/user/1"}) == "/run/user/1/phonedriver/daemon.sock"
        assert socket_path({"HOME": "/home/ada", "XDG_RUNTIME_DIR": "/run/user/1", "PHONEDRIVER_HOME": "/pd"}) == "/pd/run/daemon.sock"
        long = socket_path({"USER": "ada", "PHONEDRIVER_HOME": "/" + "x" * 120, "TMPDIR": "/tmp/t"})
        assert long.startswith("/tmp/t/phonedriver-") and long.endswith("/daemon.sock")
